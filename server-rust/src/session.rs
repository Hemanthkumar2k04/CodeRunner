//! One user's connection: its network and address, its containers and its runs.

use std::{
    collections::HashMap,
    fmt,
    pin::pin,
    sync::{Arc, Mutex, MutexGuard, PoisonError, Weak},
    time::{Duration, Instant},
};

use anyhow::Result;
use tokio::{
    sync::{self, OnceCell, mpsc},
    time::timeout,
};
use tokio_util::{
    sync::{CancellationToken, DropGuard},
    task::{TaskTracker, task_tracker::TaskTrackerToken},
};

use crate::{
    config::Limits,
    docker::{Address, Network},
    internet::OFFLINE_NOTE,
    kernel::Kernel,
    language::{Job, Language},
    queue::{Place, Slot},
    rate::RateLimit,
    runner::{self, Chunk, End, Source},
    server::Server,
};

/// How many programs one user can run at the same time.
const MAX_RUNS: usize = 5;
/// How many notebooks of one user can have a kernel.
const MAX_KERNELS: usize = 5;

/// Shown while a program or a cell is in the queue.
pub const WAITING_NOTE: &str = "[Waiting for other programs to finish...]\n";

/// Two programs that start at the same time have to wait for each other this long at most.
/// That is not worth a note.
const SHORT_WAIT: Duration = Duration::from_millis(200);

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
    pub server: Arc<Server>,
    pub limits: Limits,
    rate: RateLimit<()>,
    /// The slot that everything the user runs at the same time shares.
    slot: sync::Mutex<Weak<Slot>>,
    /// Created with the first container, so that merely opening the page costs nothing.
    network: OnceCell<Network>,
    /// Shared by the user's programs and notebooks, as if they ran on one PC.
    address: OnceCell<Address>,
    /// One clean container per language, kept for the next run.
    idle: Mutex<HashMap<Language, Container>>,
    runs: Mutex<Vec<ActiveRun>>,
    kernels: Mutex<Vec<Arc<Kernel>>>,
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
    /// Cancelled once the program and everything it started are gone.
    gone: CancellationToken,
    /// `None` if nobody can type.
    input: Option<mpsc::Sender<String>>,
}

/// A run that `input` and `stop` can already reach, though it has not started yet.
pub struct RegisteredRun {
    id: String,
    job: Job,
    stop: CancellationToken,
    input: mpsc::Receiver<String>,
    _gone: DropGuard,
    /// Makes `close` wait until the run has cleaned up.
    _unfinished: TaskTrackerToken,
}

/// The kernel for a notebook.
pub enum OpenKernel {
    Existing(Arc<Kernel>),
    /// Yet to be run. The token makes `close` wait until it has cleaned up.
    New(Arc<Kernel>, TaskTrackerToken),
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
pub fn in_words(time: Duration) -> String {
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
            slot: sync::Mutex::default(),
            network: OnceCell::new(),
            address: OnceCell::new(),
            idle: Mutex::default(),
            runs: Mutex::default(),
            kernels: Mutex::default(),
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
        let gone = CancellationToken::new();
        runs.push(ActiveRun {
            id: id.clone(),
            stop: stop.clone(),
            gone: gone.clone(),
            input: (self.visitor == Visitor::Browser).then_some(sender),
        });
        Ok(RegisteredRun {
            id,
            job,
            stop,
            input,
            _gone: gone.drop_guard(),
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
            _gone,
            _unfinished,
        } = run;
        self.stopped_before(&id).await;
        let note = async {
            let note = Chunk {
                source: Source::System,
                text: WAITING_NOTE.to_owned(),
            };
            let _ = output.send(note).await;
        };
        let turn = tokio::select! {
            () = stop.cancelled() => None,
            slot = self.wait_for_turn(note) => Some(slot),
        };
        let started = Instant::now();
        let result = match turn {
            None => Ok(Ok((End::Stopped, false, Duration::ZERO))),
            Some(Err(busy)) => Err(busy),
            Some(Ok(_slot)) => Ok(self.run_in_container(&job, &stop, input, output).await),
        };
        lock(&self.runs).retain(|active| active.id != id);

        Ok(match result? {
            Ok((end, missed_internet, time)) => {
                let (code, message) = self.describe(end);
                let offline = missed_internet && !self.is_online();
                let note = offline.then(|| OFFLINE_NOTE.to_owned());
                let messages: Vec<_> = message.into_iter().chain(note).collect();
                let message = (!messages.is_empty()).then(|| messages.join("\n"));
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

    /// Wait until the programs are gone that were stopped before this run was announced.
    /// They may hold the port that it needs, if someone stops a server and starts it again.
    async fn stopped_before(&self, run_id: &str) {
        let earlier: Vec<_> = {
            let runs = lock(&self.runs);
            let earlier = runs.iter().take_while(|run| run.id != run_id);
            let stopped = earlier.filter(|run| run.stop.is_cancelled());
            stopped.map(|run| run.gone.clone()).collect()
        };
        for gone in earlier {
            gone.cancelled().await;
        }
    }

    /// Wait until a program may run. `note` tells the user, if it takes any waiting.
    ///
    /// A user who already runs something need not wait again. Otherwise a class whose
    /// server programs take all the slots could not start a single client program.
    pub async fn wait_for_turn(&self, note: impl Future<Output = ()>) -> Result<Arc<Slot>, Busy> {
        const BUSY: Busy = Busy("The server is busy. Please try again in a moment.");
        let mut note = Some(note);
        let mut turn = pin!(self.slot.lock());
        let mut shared = match timeout(SHORT_WAIT, &mut turn).await {
            Ok(shared) => shared,
            // Another program of this user is in line, for the same slot.
            Err(_) => {
                if let Some(note) = note.take() {
                    note.await;
                }
                turn.await
            }
        };
        if let Some(slot) = shared.upgrade() {
            return Ok(slot);
        }
        let slot = match self.server.queue.enter(self.visitor == Visitor::Browser) {
            Some(Place::Ready(slot)) => slot,
            Some(Place::InLine(turn)) => {
                if let Some(note) = note {
                    note.await;
                }
                let turn = timeout(self.server.config.max_wait, turn).await;
                turn.ok().and_then(Result::ok).ok_or(BUSY)?
            }
            None => return Err(BUSY),
        };
        let slot = Arc::new(slot);
        *shared = Arc::downgrade(&slot);
        Ok(slot)
    }

    async fn run_in_container(
        &self,
        job: &Job,
        stop: &CancellationToken,
        input: mpsc::Receiver<String>,
        output: mpsc::Sender<Chunk>,
    ) -> Result<(End, bool, Duration)> {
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
        let (end, missed_internet) = result?;
        Ok((end, missed_internet, time))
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
        self.require_internet_state().await?;
        let idle = lock(&self.idle).remove(&language);
        if let Some(container) = idle {
            return Ok(container);
        }
        let network = match (language, self.visitor) {
            // Every database uses the same port, and none needs the internet.
            (Language::Sql, _) => self.network().await?.name.clone(),
            // It has no other programs to talk to.
            (_, Visitor::Script) if !self.is_online() => self.network().await?.name.clone(),
            _ => self.shared_network().await?,
        };
        let docker = &self.server.docker;
        let id = docker.create_container(&network, language).await?;
        let now = Instant::now();
        Ok(Container {
            id,
            created: now,
            last_used: now,
        })
    }

    async fn network(&self) -> Result<&Network> {
        let create = || self.server.docker.create_network(&self.id);
        self.network.get_or_try_init(create).await
    }

    /// The network for containers that share the user's address.
    async fn shared_network(&self) -> Result<String> {
        let docker = &self.server.docker;
        let create = || async { docker.create_address(self.network().await?).await };
        let address = self.address.get_or_try_init(create).await?;
        let network = docker.share(address).await?;
        self.require_internet_state().await?;
        Ok(network)
    }

    pub fn is_online(&self) -> bool {
        *self.server.internet.borrow()
    }

    /// Let the user's programs reach the internet or not, as the server says.
    pub async fn follow_internet(&self) -> Result<()> {
        let Some(address) = self.address.get() else {
            return Ok(()); // they have no way to the internet
        };
        let docker = &self.server.docker;
        let result = docker.set_online(address, || self.is_online()).await;
        // It does not matter for someone who has just left.
        if self.closing.is_cancelled() {
            return Ok(());
        }
        result
    }

    /// The same before something starts, in case it failed when the switch was used.
    /// Without internet a program can still do most things. With internet that should be
    /// off, for example during an exam, it must not start.
    async fn require_internet_state(&self) -> Result<()> {
        match self.follow_internet().await {
            Err(error) if self.is_online() => {
                tracing::error!("a user stays without internet: {error:#}");
                Ok(())
            }
            result => result,
        }
    }

    pub async fn create_notebook_container(&self) -> Result<String> {
        let network = self.shared_network().await?;
        self.server.docker.create_notebook_container(&network).await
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

    /// Send text to a program.
    pub fn input(&self, run_id: &str, text: &str) {
        for run in lock(&self.runs).iter().filter(|run| run.id == run_id) {
            if let Some(input) = &run.input {
                let _ = input.try_send(text.to_owned());
            }
        }
    }

    pub fn stop(&self, run_id: &str) {
        for run in lock(&self.runs).iter().filter(|run| run.id == run_id) {
            run.stop.cancel();
        }
    }

    /// Find or announce the kernel of a notebook.
    pub fn open_kernel(&self, notebook: &str) -> Result<OpenKernel, String> {
        let _runs = lock(&self.runs);
        if self.closing.is_cancelled() {
            return Err("The connection is closing.".to_owned());
        }
        let mut kernels = lock(&self.kernels);
        if let Some(kernel) = kernels.iter().find(|kernel| kernel.notebook == notebook) {
            return Ok(OpenKernel::Existing(kernel.clone()));
        }
        if !self.may_run() {
            return Err("Rate limit exceeded. Please wait a moment.".to_owned());
        }
        if kernels.len() >= MAX_KERNELS {
            // The client does not say when a notebook is closed. Most likely it is the
            // one that has not been used for the longest time.
            let unused = kernels.iter().enumerate();
            let unused = unused.filter_map(|(i, kernel)| Some((kernel.unused_since()?, i)));
            let Some((_, oldest)) = unused.min() else {
                return Err("Too many of your notebooks are running. Stop one first.".to_owned());
            };
            kernels.remove(oldest).shut_down();
        }
        let stop = self.closing.child_token();
        let kernel = Arc::new(Kernel::new(&self.id, notebook.to_owned(), stop));
        kernels.push(kernel.clone());
        Ok(OpenKernel::New(kernel, self.unfinished.token()))
    }

    pub fn kernel(&self, id: &str) -> Option<Arc<Kernel>> {
        let kernels = lock(&self.kernels);
        kernels.iter().find(|kernel| kernel.id == id).cloned()
    }

    pub fn forget_kernel(&self, kernel: &Kernel) {
        lock(&self.kernels).retain(|other| other.id != kernel.id);
    }

    /// Returns once the user has left.
    pub async fn closed(&self) {
        self.closing.cancelled().await;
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
        if let Some(address) = self.address.get() {
            self.server.docker.remove_address(address).await;
        }
        if let Some(network) = self.network.get() {
            self.server.docker.remove_network(&network.name).await;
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
