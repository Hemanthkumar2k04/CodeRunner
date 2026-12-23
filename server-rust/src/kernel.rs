//! The kernel of a notebook: a Python process in a container of its own. It runs one
//! cell after the other and keeps the variables in between.
//!
//! `kernel.py` is the part inside the container. What it sends is not to be trusted, as
//! the cells can send the same. All they can fool with it is their own notebook.

use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use futures_util::StreamExt;
use serde::Deserialize;
use tokio::{
    io::AsyncWriteExt,
    sync::{Notify, mpsc},
    time::{Instant, sleep, sleep_until, timeout},
};
use tokio_util::sync::CancellationToken;

use crate::{
    docker::Program,
    files::MAX_TOTAL_BYTES,
    internet::{OFFLINE_NOTE, Signs},
    runner::Decoder,
    session::{Session, WAITING_NOTE, in_words, lock},
};

const SCRIPT: &str = include_str!("kernel.py");
const START_TIMEOUT: Duration = Duration::from_secs(30);

/// How long a cell may take to react to an interrupt from the user, before they are told
/// what else they can do, and from the server, before it restarts the kernel.
const PATIENCE: Duration = Duration::from_secs(3);

const MAX_WAITING_CELLS: usize = 1000;
/// Images per cell, together. They do not count as printed text.
const MAX_IMAGE_BYTES: usize = 20_000_000;

/// What to tell the user, in order.
#[derive(Debug, PartialEq)]
pub enum Event {
    /// The kernel is ready for cells.
    Started,
    Restarted,
    Status(Status),
    CellStarted {
        cell: String,
        count: u64,
    },
    Output {
        cell: String,
        kind: Kind,
        content: String,
    },
    CellDone {
        cell: String,
    },
    Interrupted,
    /// Something went wrong that is not about a single cell.
    Failed(String),
    ShutDown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Starting,
    Idle,
    Busy,
    Dead,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Stdout,
    Stderr,
    Error,
    /// A PNG in Base64.
    Image,
}

/// What others need to use a kernel. `run` does the work.
pub struct Kernel {
    pub id: String,
    pub notebook: String,
    state: Mutex<State>,
    cell_arrived: Notify,
    restart: Notify,
    stop: CancellationToken,
}

struct State {
    phase: Phase,
    waiting: VecDeque<Cell>,
    /// The cell that runs now or is the next to run, and what interrupts it.
    current: Option<(String, Arc<Notify>)>,
    last_used: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Starting,
    Ready,
    /// Python is gone. Only a restart helps.
    Dead,
}

struct Cell {
    id: String,
    code: String,
}

impl Kernel {
    pub fn new(session: &str, notebook: String, stop: CancellationToken) -> Self {
        static NUMBER: AtomicU64 = AtomicU64::new(1);
        let number = NUMBER.fetch_add(1, Ordering::Relaxed);
        Self {
            id: format!("kernel-{session}-{number}"),
            notebook,
            state: Mutex::new(State {
                phase: Phase::Starting,
                waiting: VecDeque::new(),
                current: None,
                last_used: Instant::now(),
            }),
            cell_arrived: Notify::new(),
            restart: Notify::new(),
            stop,
        }
    }

    /// Run a cell once those before it are done. Returns whether there are any.
    pub fn execute(&self, id: String, code: String) -> Result<bool, &'static str> {
        let mut state = lock(&self.state);
        let size: usize = state.waiting.iter().map(|cell| cell.code.len()).sum();
        if state.waiting.len() >= MAX_WAITING_CELLS || size + code.len() > MAX_TOTAL_BYTES {
            return Err("Too many cells are waiting to run.");
        }
        state.waiting.push_back(Cell { id, code });
        self.cell_arrived.notify_one();
        if state.phase == Phase::Dead {
            self.start_afresh(&mut state);
        }
        Ok(state.current.is_some())
    }

    /// Interrupt the running cell and forget those that wait. Like the next two, this
    /// returns the cells that the user should be told about, as they will not run.
    pub fn interrupt(&self) -> Vec<String> {
        let mut state = lock(&self.state);
        if let Some((_, interrupt)) = &state.current {
            interrupt.notify_one();
        }
        state.waiting.drain(..).map(|cell| cell.id).collect()
    }

    /// Start afresh, without variables and without the cells that wait.
    pub fn restart(&self) -> Vec<String> {
        let mut state = lock(&self.state);
        state.waiting.clear();
        self.start_afresh(&mut state);
        vec![] // the client empties the notebook's output itself
    }

    /// Make sure that the kernel runs, after the notebook was opened again.
    /// If this does not return `Ready`, `Event::Started` will follow.
    pub fn wake(&self) -> Phase {
        let mut state = lock(&self.state);
        let phase = state.phase;
        if phase == Phase::Dead {
            self.start_afresh(&mut state);
        }
        phase
    }

    /// Ask for a new process, unless one is on its way. A second one would lose what the
    /// first cells did in the first one.
    fn start_afresh(&self, state: &mut State) {
        if state.phase != Phase::Starting {
            state.phase = Phase::Starting;
            self.restart.notify_one();
        }
    }

    pub fn shut_down(&self) -> Vec<String> {
        self.stop.cancel();
        vec![]
    }

    /// When the kernel was last used, or `None` if it is in use.
    pub fn unused_since(&self) -> Option<Instant> {
        let state = lock(&self.state);
        let in_use = state.phase == Phase::Starting || state.current.is_some();
        (!in_use && state.waiting.is_empty()).then_some(state.last_used)
    }

    async fn next_cell(&self) -> (Cell, Arc<Notify>) {
        loop {
            {
                let mut state = lock(&self.state);
                if let Some(cell) = state.waiting.pop_front() {
                    let interrupt = Arc::new(Notify::new());
                    state.current = Some((cell.id.clone(), interrupt.clone()));
                    return (cell, interrupt);
                }
            }
            self.cell_arrived.notified().await;
        }
    }

    /// Note that no cell runs any more. Returns whether others wait.
    fn finish_cell(&self) -> bool {
        let mut state = lock(&self.state);
        state.current = None;
        state.last_used = Instant::now();
        !state.waiting.is_empty()
    }
}

impl Kernel {
    /// End all cells because Python is gone.
    async fn end_cells(&self, events: &mpsc::Sender<Event>) {
        let (current, waiting) = {
            let mut state = lock(&self.state);
            state.phase = Phase::Dead;
            state.last_used = Instant::now();
            let waiting = std::mem::take(&mut state.waiting);
            (state.current.take(), waiting)
        };
        if let Some((cell, _)) = current {
            let _ = events.send(Event::CellDone { cell }).await;
        }
        for Cell { id: cell, .. } in waiting {
            let not_run = Event::Output {
                cell: cell.clone(),
                kind: Kind::Error,
                content: NOT_RUN.to_owned(),
            };
            let _ = events.send(not_run).await;
            let _ = events.send(Event::CellDone { cell }).await;
        }
    }
}

/// Why a kernel's process is over, or should be.
enum End {
    Restart,
    Exited,
    /// Nobody has used it for a long time.
    Unused,
}

struct Worker<'a> {
    kernel: &'a Kernel,
    session: &'a Session,
    container: &'a str,
    events: &'a mpsc::Sender<Event>,
}

/// Run a kernel until it is shut down. When this returns, its container is gone.
pub async fn run(kernel: &Kernel, session: &Session, events: mpsc::Sender<Event>) {
    let docker = &session.server.docker;
    let result = match session.create_notebook_container().await {
        Ok(container) => {
            let worker = Worker {
                kernel,
                session,
                container: &container,
                events: &events,
            };
            let result = tokio::select! {
                () = kernel.stop.cancelled() => None,
                result = worker.work() => Some(result),
            };
            // First, so that the notebook gets a new kernel if it is used from here on.
            session.forget_kernel(kernel);
            docker.remove_container(&container).await;
            result
        }
        Err(error) => {
            session.forget_kernel(kernel);
            Some(Err(error))
        }
    };
    kernel.end_cells(&events).await;
    let message = match result {
        None => {
            let _ = events.send(Event::ShutDown).await;
            return;
        }
        Some(Ok(())) => format!(
            "The kernel was stopped after {} without use. Its variables are gone.",
            in_words(session.server.config.notebook_ttl)
        ),
        Some(Err(error)) => {
            tracing::error!("kernel failed: {error:#}");
            format!("{error:#}")
        }
    };
    let _ = events.send(Event::Failed(message)).await;
    let _ = events.send(Event::Status(Status::Dead)).await;
}

impl Worker<'_> {
    async fn tell(&self, event: Event) {
        let _ = self.events.send(event).await;
    }

    async fn show(&self, cell: &str, kind: Kind, content: impl Into<String>) {
        self.tell(Event::Output {
            cell: cell.to_owned(),
            kind,
            content: content.into(),
        })
        .await;
    }

    /// Returns when nobody has used the kernel for a long time.
    async fn work(&self) -> Result<()> {
        let docker = &self.session.server.docker;
        docker.upload(self.container, &[]).await?; // makes the work folder writable
        let mut process = self.start().await?;
        loop {
            match self.serve(&mut process).await? {
                End::Unused => return Ok(()),
                End::Restart => {}
                End::Exited => {
                    self.explain_exit(&process.program.exec_id).await?;
                    tokio::select! {
                        () = self.kernel.restart.notified() => {}
                        () = sleep(self.session.server.config.notebook_ttl) => return Ok(()),
                    }
                }
            }
            lock(&self.kernel.state).phase = Phase::Starting;
            self.tell(Event::Status(Status::Starting)).await;
            docker.end_programs(self.container).await?;
            process = self.start().await?;
            self.tell(Event::Restarted).await;
        }
    }

    async fn start(&self) -> Result<Process> {
        let docker = &self.session.server.docker;
        let program = docker
            .start(self.container, &["python", "-c", SCRIPT])
            .await?;
        let mut process = Process {
            program,
            id: 0,
            reader: Reader::default(),
            messages: VecDeque::new(),
            cells_run: 0,
        };
        let mut printed = String::new();
        let ready = async {
            loop {
                match process.next().await? {
                    Some(Message::Ready(id)) => return Ok(id),
                    Some(Message::Stdout(text)) => printed.push_str(&text),
                    Some(_) => {}
                    None => bail!("Python stopped: {}", printed.trim()),
                }
            }
        };
        let ready = timeout(START_TIMEOUT, ready).await;
        process.id = ready
            .context("it took too long")
            .flatten()
            .context("The notebook could not start")?;
        lock(&self.kernel.state).phase = Phase::Ready;
        self.tell(Event::Started).await;
        Ok(process)
    }

    /// Tell the user why Python is gone, and that waiting cells will not run.
    async fn explain_exit(&self, exec_id: &str) -> Result<()> {
        let docker = &self.session.server.docker;
        let code = docker.exit_code(exec_id).await?;
        let why = match code {
            137 => "was killed, most likely because it used too much memory".to_owned(),
            code => format!("stopped with exit code {code}"),
        };
        self.kernel.end_cells(self.events).await;
        let message = format!("The kernel {why}. Its variables are gone.");
        self.tell(Event::Failed(message)).await;
        self.tell(Event::Status(Status::Dead)).await;
        Ok(())
    }

    /// Run cells as they come.
    async fn serve(&self, process: &mut Process) -> Result<End> {
        let ttl = self.session.server.config.notebook_ttl;
        let mut last: Option<(String, Budget)> = None;
        let mut unused = Instant::now() + ttl;
        loop {
            let (cell, interrupt) = tokio::select! {
                biased; // cells that came after a restart are for the new process
                () = self.kernel.restart.notified() => return Ok(End::Restart),
                next = self.kernel.next_cell() => next,
                () = sleep_until(unused) => return Ok(End::Unused),
                message = process.next() => {
                    // From something that the last cell left running.
                    let Some(message) = message? else { return Ok(End::Exited) };
                    if let Some((cell, budget)) = &mut last {
                        self.pass_on(cell, message, budget).await;
                    }
                    continue;
                }
            };
            self.tell(Event::Status(Status::Busy)).await;
            let mut budget = Budget {
                text: self.session.limits.output,
                images: MAX_IMAGE_BYTES,
                signs: Signs::default(),
            };
            let running = self.run_cell(process, &cell, &interrupt, &mut budget);
            let end = running.await?;
            if budget.signs.found && !self.session.is_online() {
                let note = format!("{OFFLINE_NOTE}\n");
                self.show(&cell.id, Kind::Stderr, note).await;
            }
            let others_wait = self.kernel.finish_cell();
            self.tell(Event::CellDone {
                cell: cell.id.clone(),
            })
            .await;
            match end {
                CellEnd::Finished => {}
                CellEnd::Interrupted => self.tell(Event::Interrupted).await,
                CellEnd::Kernel(end) => return Ok(end),
            }
            if !others_wait {
                self.tell(Event::Status(Status::Idle)).await;
            }
            last = Some((cell.id, budget));
            unused = Instant::now() + ttl;
        }
    }

    async fn run_cell(
        &self,
        process: &mut Process,
        cell: &Cell,
        interrupt: &Notify,
        budget: &mut Budget,
    ) -> Result<CellEnd> {
        let note = self.show(&cell.id, Kind::Stderr, WAITING_NOTE);
        let turn = tokio::select! {
            turn = self.session.wait_for_turn(note) => turn,
            () = interrupt.notified() => {
                self.show(&cell.id, Kind::Error, NOT_RUN).await;
                return Ok(CellEnd::Interrupted);
            }
            () = self.kernel.restart.notified() => return Ok(CellEnd::Kernel(End::Restart)),
        };
        let _slot = match turn {
            Ok(slot) => slot,
            Err(busy) => {
                self.show(&cell.id, Kind::Error, busy.to_string()).await;
                return Ok(CellEnd::Finished);
            }
        };

        process.cells_run += 1;
        self.tell(Event::CellStarted {
            cell: cell.id.clone(),
            count: process.cells_run,
        })
        .await;
        if process.send(&cell.code).await.is_err() {
            return Ok(CellEnd::Kernel(End::Exited));
        }

        let limits = self.session.limits;
        let time_is_up = Instant::now() + limits.time;
        let mut idle_since = Instant::now();
        let mut interrupted = false;
        let mut asked = Asked::Nobody;
        loop {
            let too_late = match asked {
                Asked::Nobody => time_is_up.min(idle_since + limits.idle),
                Asked::User(at) | Asked::Server(at) => at + PATIENCE,
            };
            let over_limit = tokio::select! {
                message = process.next() => match message? {
                    None => return Ok(CellEnd::Kernel(End::Exited)),
                    Some(Message::Done) => break,
                    // What it says about being interrupted does not matter then.
                    Some(_) if matches!(asked, Asked::Server(_)) => continue,
                    Some(message) => {
                        idle_since = Instant::now();
                        if self.pass_on(&cell.id, message, budget).await {
                            continue;
                        }
                        format!("it printed more than {} bytes", limits.output)
                    }
                },
                () = self.kernel.restart.notified() => {
                    return Ok(CellEnd::Kernel(End::Restart));
                }
                () = interrupt.notified() => {
                    interrupted = true;
                    self.interrupt(process.id).await;
                    if matches!(asked, Asked::Nobody) {
                        asked = Asked::User(Instant::now());
                    }
                    continue;
                }
                () = sleep_until(too_late) => match asked {
                    Asked::User(_) => {
                        let hint = "The cell does not react to the interrupt. You can restart \
                                    the kernel to stop it, but that deletes the variables.\n";
                        self.show(&cell.id, Kind::Error, hint).await;
                        asked = Asked::Nobody;
                        continue;
                    }
                    Asked::Server(_) => {
                        let message = "It did not react, so the kernel was restarted. Its \
                                       variables are gone.\n";
                        self.show(&cell.id, Kind::Error, message).await;
                        return Ok(CellEnd::Kernel(End::Restart));
                    }
                    Asked::Nobody if Instant::now() >= time_is_up => {
                        format!("it ran for more than {}", in_words(limits.time))
                    }
                    Asked::Nobody => {
                        format!("nothing was printed for {}", in_words(limits.idle))
                    }
                },
            };
            let message = format!("Stopped: {over_limit}.\n");
            self.show(&cell.id, Kind::Error, message).await;
            self.interrupt(process.id).await;
            asked = Asked::Server(Instant::now());
        }
        Ok(if interrupted {
            CellEnd::Interrupted
        } else {
            CellEnd::Finished
        })
    }

    async fn interrupt(&self, process: u32) {
        let docker = &self.session.server.docker;
        if let Err(error) = docker.interrupt(self.container, process).await {
            tracing::warn!("{error:#}"); // e.g. because Python has just exited
        }
    }

    /// Show what the kernel sent, as far as the budget allows. Returns whether it did.
    async fn pass_on(&self, cell: &str, message: Message, budget: &mut Budget) -> bool {
        let (left, kind, content) = match message {
            Message::Stdout(text) => (&mut budget.text, Kind::Stdout, text),
            Message::Stderr(text) => (&mut budget.text, Kind::Stderr, text),
            Message::Error(text) => (&mut budget.text, Kind::Error, text),
            Message::Image(data) => (&mut budget.images, Kind::Image, data),
            Message::Ready(_) | Message::ImagePart(_) | Message::ImageEnd | Message::Done => {
                return true;
            }
        };
        let allowed = content.len() <= *left;
        if allowed {
            *left -= content.len();
            if kind != Kind::Image {
                budget.signs.look(&content);
            }
            self.show(cell, kind, content).await;
        } else {
            *left = 0;
        }
        allowed
    }
}

/// Shown in cells that were waiting when something went wrong before their turn.
pub const NOT_RUN: &str = "This cell was not run.\n";

enum CellEnd {
    Finished,
    Interrupted,
    Kernel(End),
}

/// Who has asked the running cell to stop, and when.
enum Asked {
    Nobody,
    User(Instant),
    Server(Instant),
}

/// How many more bytes a cell may show, and what it has shown so far.
struct Budget {
    text: usize,
    images: usize,
    signs: Signs,
}

struct Process {
    program: Program,
    /// The process ID in the container.
    id: u32,
    reader: Reader,
    messages: VecDeque<Message>,
    cells_run: u64,
}

impl Process {
    async fn send(&mut self, code: &str) -> Result<()> {
        let line = serde_json::to_string(code)? + "\n";
        self.program.input.write_all(line.as_bytes()).await?;
        Ok(self.program.input.flush().await?)
    }

    /// The next message, or `None` once Python has exited. Nothing is lost if this is
    /// cancelled.
    async fn next(&mut self) -> Result<Option<Message>> {
        loop {
            if let Some(message) = self.messages.pop_front() {
                return Ok(Some(message));
            }
            match self.program.output.next().await {
                Some(log) => {
                    let bytes = log?.into_bytes();
                    self.reader.read(&bytes, &mut self.messages)?;
                }
                None => return Ok(None),
            }
        }
    }
}

#[derive(Debug, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Message {
    /// Python is ready for cells. Comes with its process ID.
    Ready(u32),
    /// Whatever is not a message.
    #[serde(skip)]
    Stdout(String),
    Stderr(String),
    Error(String),
    ImagePart(String),
    ImageEnd,
    /// Put together from its parts.
    #[serde(skip)]
    Image(String),
    /// The cell has finished.
    Done,
}

/// How `send` in kernel.py marks a message.
const START: &[u8] = b"\x1b_coderunner:";
const END: &[u8] = b"\x1b\\";
/// Linux does not mix up writes to a pipe up to this size.
const MAX_MESSAGE_BYTES: usize = 4096;

/// Tells messages from printed text.
#[derive(Default)]
struct Reader {
    pending: Vec<u8>,
    text: Decoder,
    image: String,
}

fn find(bytes: &[u8], pattern: &[u8]) -> Option<usize> {
    bytes
        .windows(pattern.len())
        .position(|window| window == pattern)
}

impl Reader {
    fn read(&mut self, bytes: &[u8], messages: &mut VecDeque<Message>) -> Result<()> {
        self.pending.extend_from_slice(bytes);
        let pending = std::mem::take(&mut self.pending);
        let mut rest = pending.as_slice();
        while let Some(start) = find(rest, START) {
            self.print(&rest[..start], messages);
            rest = &rest[start..];
            let body = &rest[START.len()..];
            let searched = &body[..body.len().min(MAX_MESSAGE_BYTES)];
            match find(searched, END) {
                None if searched.len() < MAX_MESSAGE_BYTES => {
                    self.pending = rest.to_vec(); // the end has yet to come
                    return Ok(());
                }
                Some(end) if let Ok(message) = serde_json::from_slice(&body[..end]) => {
                    self.receive(message, messages)?;
                    rest = &body[end + END.len()..];
                }
                // Something else that looks like the start of a message.
                _ => {
                    self.print(START, messages);
                    rest = body;
                }
            }
        }
        // The last bytes may be the beginning of a message.
        let kept = (1..START.len())
            .rev()
            .find(|length| rest.ends_with(&START[..*length]))
            .unwrap_or(0);
        let (text, start) = rest.split_at(rest.len() - kept);
        self.print(text, messages);
        self.pending = start.to_vec();
        Ok(())
    }

    fn print(&mut self, bytes: &[u8], messages: &mut VecDeque<Message>) {
        let text = self.text.decode(bytes);
        if !text.is_empty() {
            messages.push_back(Message::Stdout(text));
        }
    }

    fn receive(&mut self, message: Message, messages: &mut VecDeque<Message>) -> Result<()> {
        match message {
            Message::ImagePart(part) => {
                self.image.push_str(&part);
                ensure!(
                    self.image.len() <= MAX_IMAGE_BYTES,
                    "An image is too large."
                );
            }
            Message::ImageEnd => {
                messages.push_back(Message::Image(std::mem::take(&mut self.image)));
            }
            message => {
                if message == Message::Done {
                    self.image.clear(); // an interrupt can leave half an image
                }
                messages.push_back(message);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use futures_util::FutureExt;

    use super::*;

    /// Read `bytes` in pieces of the given size, joining neighbouring text.
    fn read(bytes: &[u8], size: usize) -> Vec<Message> {
        let mut reader = Reader::default();
        let mut messages = VecDeque::new();
        for piece in bytes.chunks(size) {
            reader.read(piece, &mut messages).unwrap();
        }
        let mut joined = Vec::new();
        for message in messages {
            match (joined.last_mut(), message) {
                (Some(Message::Stdout(text)), Message::Stdout(more)) => text.push_str(&more),
                (_, message) => joined.push(message),
            }
        }
        joined
    }

    fn message(json: &str) -> String {
        format!("\x1b_coderunner:{json}\x1b\\")
    }

    #[test]
    fn tells_messages_from_text_however_they_are_split() {
        let stream = [
            message(r#"{"ready": 7}"#),
            "héllo\n".into(),
            message(r#"{"stderr": "a\u001b\\b 🦀"}"#),
            message(r#"{"image_part": "iVBO"}"#),
            message(r#"{"image_part": "Rw0K"}"#),
            message(r#"{"image_end": null}"#),
            "\x1b[31mred\x1b".into(),
            message(r#"{"error": "oops"}"#),
            message(r#"{"done": null}"#),
            "later".into(),
        ]
        .concat();
        let text = |text: &str| Message::Stdout(text.into());
        for size in 1..=stream.len() {
            assert_eq!(
                read(stream.as_bytes(), size),
                [
                    Message::Ready(7),
                    text("héllo\n"),
                    Message::Stderr("a\u{1b}\\b 🦀".into()),
                    Message::Image("iVBORw0K".into()),
                    text("\x1b[31mred\x1b"),
                    Message::Error("oops".into()),
                    Message::Done,
                    text("later"),
                ],
                "in pieces of {size}"
            );
        }
    }

    #[test]
    fn treats_anything_else_as_text() {
        let done = message(r#"{"done": null}"#);
        let long = "x".repeat(2 * MAX_MESSAGE_BYTES);
        for fake in [
            message("nonsense"),
            message(r#"{"stdout": "not a message"}"#),
            message(r#"{"ready": "x"}"#),
            format!("\x1b_coderunner:{long}"),
            "\x1b_coderunner:\x1b_coderunner:".into(),
        ] {
            let stream = format!("{fake}{done}");
            for size in [1, 7, 5000, stream.len()] {
                let expected = [Message::Stdout(fake.clone()), Message::Done];
                assert_eq!(read(stream.as_bytes(), size), expected);
            }
        }
    }

    #[test]
    fn forgets_half_an_image_and_refuses_a_huge_one() {
        let half = message(r#"{"image_part": "half"}"#) + &message(r#"{"done": null}"#);
        let whole = message(r#"{"image_part": "whole"}"#) + &message(r#"{"image_end": null}"#);
        assert_eq!(
            read((half + &whole).as_bytes(), 1000),
            [Message::Done, Message::Image("whole".into())]
        );

        let mut reader = Reader::default();
        let part = message(&format!(r#"{{"image_part": "{}"}}"#, "x".repeat(4000)));
        let mut parts = std::iter::repeat_n(part.as_bytes(), MAX_IMAGE_BYTES / 4000 + 1);
        assert!(parts.any(|part| reader.read(part, &mut VecDeque::new()).is_err()));
    }

    #[test]
    fn restarts_once_however_often_it_is_asked() {
        let kernel = Kernel::new("s", "n".into(), CancellationToken::new());
        let restarts = || kernel.restart.notified().now_or_never().is_some();
        kernel.restart();
        assert!(!restarts(), "it is starting anyway");

        lock(&kernel.state).phase = Phase::Dead;
        for id in ["a", "b"] {
            kernel.execute(id.into(), "1".into()).unwrap();
            assert_eq!(restarts(), id == "a");
        }
        assert_eq!(kernel.wake(), Phase::Starting);
        assert!(!restarts());

        lock(&kernel.state).phase = Phase::Ready;
        assert_eq!(kernel.wake(), Phase::Ready);
        assert!(!restarts());
        kernel.restart();
        kernel.restart();
        assert!(restarts() && !restarts());
        assert!(lock(&kernel.state).waiting.is_empty());
    }

    #[test]
    fn keeps_cells_in_order_and_forgets_them_on_interrupt() {
        let kernel = Kernel::new("s", "n".into(), CancellationToken::new());
        assert!(kernel.interrupt().is_empty());
        assert_eq!(kernel.unused_since(), None, "it is starting");
        lock(&kernel.state).phase = Phase::Ready;
        assert!(kernel.unused_since().is_some());

        for id in ["a", "b", "c"] {
            assert_eq!(kernel.execute(id.into(), "1".into()), Ok(false));
        }
        assert_eq!(kernel.unused_since(), None);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let (cell, _) = runtime.block_on(kernel.next_cell());
        assert_eq!(cell.id, "a");
        assert_eq!(kernel.execute("d".into(), "1".into()), Ok(true));
        assert_eq!(kernel.interrupt(), ["b", "c", "d"]);
        assert!(!kernel.finish_cell());
        assert!(kernel.unused_since().is_some());

        let huge = "x".repeat(MAX_TOTAL_BYTES);
        assert!(kernel.execute("e".into(), huge).is_ok());
        assert!(kernel.execute("f".into(), "1".into()).is_err());
    }
}
